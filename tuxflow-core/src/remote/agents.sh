#!/usr/bin/env bash
# tuxflow-agents — the TuxFlow agents running on this host, for a phone.
#
# TuxFlow installs this into ~/.local/bin on every remote host it opens
# projects on (core `remote/launch.rs`, which embeds this file); edit it
# there, not on a host — the next install replaces it.
#
# Over ssh from a phone: one keypress attaches to an agent's session,
# detaching (Ctrl+b d) brings the list back, q quits. The list redraws
# every 15 s so the working/idle marks stay current, and at once when an
# agent rings. n starts a stopped agent: pick the project, then the agent,
# then — for an agent that can — a new conversation, the last one continued,
# or one picked from the agent's own list of earlier conversations.
#
#   tuxflow-agents          interactive picker
#   tuxflow-agents --list   print the running agents once and exit
#
# The TuxFlow Android app (android/ in the repo) runs the same lists through
# machine-readable modes instead of the keypress UI — see "The app's half"
# near the end. One script serves both, so the picker and the app can never
# disagree about which agents exist or how one is started.
#
# Agents only: a phone is for steering them, and dev servers and terminals
# are noise there. The kind comes from the launch files' category header,
# so a session no launch list knows (its project was removed from TuxFlow)
# is not shown either.
#
# A bell in ANY agent's session reaches the phone, not just the one it is
# attached to (Claude Code rings when it finishes, with
# preferredNotifChannel = terminal_bell): tmux would only ring the clients
# of the ringing session, so the picker sets the server's alert-bell hook
# to call `tuxflow-agents --bell <session>`, which rings every terminal a
# picker is running on. Only those — the desktop's own clients never hear
# another session's bell, or TuxFlow would notify for the wrong agent.
#
# Running sessions come from tmux: TuxFlow runs every remote process in its
# own session on the `tuxflow` server, named tf-<process>-<hash> and started
# in the project directory.
#
# Starting comes from TuxFlow's launch lists (core `remote/launch.rs`): the
# desktop app writes, per project, the exact script its own spawn runs here,
# under ~/.local/state/tuxflow/launch/<project>/. Running one gives the same
# session name, environment and exit handling as pressing ▶ on the desktop,
# which then adopts the session and shows it running. Nothing about session
# names or the tmux setup is worked out here — only the file headers are
# read, and FORMAT below must match core's `launch::FORMAT`. Resuming is
# the same: beside an agent's <file>.sh the desktop writes <file>.resume
# and <file>.pick where the agent has such a command, and <file>.task where
# it can start on a first message; which agents do is its table, not this
# script's.
#
# Testing: point it at a scratch server, never the live one —
#   TUXFLOW_TMUX_SOCKET=scratch TUXFLOW_LAUNCH_DIR=/tmp/lists tuxflow-agents --list
# (core's tests/agents_picker_test.rs does exactly that).

set -u
shopt -s extglob

LIVE_SOCK=tuxflow
SOCK=${TUXFLOW_TMUX_SOCKET:-$LIVE_SOCK}                       # override only to test against a scratch server
LAUNCH=${TUXFLOW_LAUNCH_DIR:-$HOME/.local/state/tuxflow/launch} # likewise
FORMAT="# tuxflow-launch 1"
# The pane title goes last: it is free text and may itself contain a '|'.
# Activity is the WINDOW's: it moves when the agent prints. session_activity
# moves only on a client's keys or attach, so an agent working on its own, or
# one answered by output, read as idle and its bell as never answered.
FMT='#{session_id}|#{session_name}|#{session_path}|#{session_attached}|#{window_activity}|#{session_created}|#{host}|#{pane_title}'
WORKING_SECS=5 # output within this window = "working", as TuxFlow's own signal
REFRESH_SECS=15 # list redraw; r redraws at once
STATE=$HOME/.local/state/tuxflow/agents
CLIENTS=$STATE/clients # <picker pid> -> its terminal, for --bell to ring
RANG=$STATE/rang       # <session>, touched by --bell, cleared on attach
# <session>: the task its .task twin starts on (launch.rs TASK_DIR).
TASKS=$STATE/tasks
SELF=$(realpath -s "$0")

# The alert-bell hook names the picker that set it, and on the live server
# that may only be the installed one: a copy run from elsewhere (a test, an
# old checkout) would take the hook over on its first redraw, and once that
# copy was deleted every bell failed with 127 into whatever pane was open.
# A copy still owns the hook of a scratch server it was pointed at.
# "Installed" is what PATH finds, else where TuxFlow installs it (a bare
# `ssh host cmd` has no ~/.local/bin on PATH, and that is exactly how a
# test copy gets run); with neither present this one is all there is.
INSTALLED=$(command -v tuxflow-agents 2>/dev/null) || INSTALLED=$HOME/.local/bin/tuxflow-agents
OWNS_HOOK=1
if [[ $SOCK == "$LIVE_SOCK" && -e $INSTALLED && $(realpath "$INSTALLED") != "$(realpath "$0")" ]]; then
    OWNS_HOOK=0
fi

if [[ -t 1 ]]; then
    B=$'\e[1m' D=$'\e[2m' G=$'\e[32m' Y=$'\e[33m' R=$'\e[31m' O=$'\e[0m'
else
    B= D= G= Y= R= O=
fi

ids=()
names=()
declare -A titles=() # session name -> sidebar title, from the launch lists
declare -A kinds=()  # session name -> category (agent, command, ...), likewise
declare -A live=()   # session name -> 1 while tmux has it

cls() { clear 2>/dev/null || printf '\e[H\e[2J'; }

# Server-global setup, done before every attach and on every redraw because
# the server may have restarted since (TuxFlow starts it with -f /dev/null).
# A server that does not exist yet (a launch script starts it) gets it on
# the next redraw.
#
# Phone keyboards (Termius's on-screen Ctrl) often keep Ctrl held for the
# key after it, so Ctrl+b d arrives as Ctrl+b Ctrl+d: bind that to detach
# too. Plain Ctrl+b d always works.
prime() {
    tmux -L "$SOCK" bind-key -T prefix C-d detach-client 2>/dev/null
    ((OWNS_HOOK)) || return 0
    tmux -L "$SOCK" set-hook -g alert-bell \
        "run-shell -b \"TUXFLOW_TMUX_SOCKET=$SOCK $SELF --bell '#{session_name}'\"" 2>/dev/null
}

# Make this terminal one that --bell rings. The pid is checked against its
# terminal before every ring, so a stale entry (a picker killed by a dropped
# connection) can never ring whoever got that pty next.
# The entry's mtime doubles as "when the list was last drawn" (stamp).
register() {
    mkdir -p "$CLIENTS" "$RANG"
    MYTTY=$(tty 2>/dev/null) || return
    stamp
    trap 'rm -f "$CLIENTS/$$"' EXIT
    trap 'exit 129' HUP
    trap 'exit 143' TERM
}
stamp() { [[ -n ${MYTTY:-} ]] && printf '%s\n' "$MYTTY" >"$CLIENTS/$$"; }

# A bell since the list was drawn: ring() recreates its marker, which moves
# the directory's mtime.
bell_since_draw() { [[ -n ${MYTTY:-} && $RANG -nt $CLIENTS/$$ ]]; }

# Called by the alert-bell hook. tmux has already rung the clients attached
# to $1 itself; ring every other registered picker terminal, and say which
# session it was to one attached elsewhere.
ring() {
    local session=$1 f pid tty ctty csess project title
    local -A on=()
    load_titles
    [[ ${kinds[$session]:-} == agent ]] || return 0
    # The marker outlives the bell, so a phone that connects later still
    # sees what rang — even if no picker has ever run on this host.
    mkdir -p "$RANG"
    rm -f "$RANG/$session"
    : >"$RANG/$session" 2>/dev/null
    while IFS='|' read -r ctty csess; do
        on[$ctty]=$csess
    done < <(tmux -L "$SOCK" list-clients -F '#{client_tty}|#{session_name}' 2>/dev/null)
    for f in "$CLIENTS"/*; do
        [[ -f $f ]] || continue
        pid=${f##*/}
        tty=$(<"$f")
        if [[ $(readlink "/proc/$pid/fd/0" 2>/dev/null) != "$tty" ]]; then
            rm -f "$f"
            continue
        fi
        [[ ${on[$tty]:-} == "$session" ]] && continue
        printf '\a' >"$tty" 2>/dev/null
        if [[ -n ${on[$tty]:-} ]]; then
            if [[ -z ${title:-} ]]; then
                title=${titles[$session]:-$session}
                project=$(tmux -L "$SOCK" display-message -p -t "=$session:" '#{session_path}' 2>/dev/null)
                project=${project##*/}
            fi
            tmux -L "$SOCK" display-message -c "$tty" -d 4000 \
                "$title ($project) rang - Ctrl+b d to switch" 2>/dev/null
        fi
    done
}

ago() {
    local s=$1
    if ((s < 60)); then
        echo "${s}s"
    elif ((s < 3600)); then
        echo "$((s / 60))m"
    elif ((s < 86400)); then
        echo "$((s / 3600))h"
    else
        echo "$((s / 86400))d"
    fi
}

# Value of one "# key: value" header line in a launch file.
header() {
    local file=$1 key=$2 line
    while IFS= read -r line; do
        [[ $line == "# $key: "* ]] && { printf '%s' "${line#"# $key: "}"; return 0; }
        [[ $line == "#"* ]] || return 1
    done <"$file"
    return 1
}

# A launch file or project file this version understands.
known() { [[ $(sed -n '2p;1p' "$1" 2>/dev/null) == *"$FORMAT"* ]]; }

# Every agent launch file as "<file>|<session>", in one awk pass (per-file
# header calls made the start picker take 5 s with ~160 files).
agent_files() {
    awk -v fmt="$FORMAT" '
        FNR == 1 { ok = 0; s = ""; c = ""; t = "" }
        FNR <= 2 && index($0, fmt) { ok = 1 }
        /^# session: / { s = substr($0, 12) }
        /^# category: / { c = substr($0, 13) }
        /^# title: / { t = substr($0, 10) }
        !/^#/ { if (ok && c == "agent" && s != "") print FILENAME "|" s "|" t; nextfile }
    ' "$@" 2>/dev/null
}

# Every project file as "<its directory>|<name>|<dir>|<icon hash>", in one
# awk pass, as agent_files does for the launch files. A file this version
# does not understand is left out.
project_files() {
    awk -v fmt="$FORMAT" '
        function out() { if (ok && f != "") print substr(f, 1, length(f) - 8) "|" p "|" d "|" i }
        FNR == 1 { out(); f = FILENAME; ok = 0; p = ""; d = ""; i = "" }
        FNR <= 2 && index($0, fmt) { ok = 1 }
        /^# project: / { p = substr($0, 12) }
        /^# dir: / { d = substr($0, 8) }
        /^# icon: / { i = substr($0, 9) }
        END { out() }
    ' "$@" 2>/dev/null
}

# One awk pass over every launch file — per-file header calls forked twice
# per file and made each redraw take 1.5 s with ~160 files.
load_titles() {
    local session kind title
    titles=() kinds=()
    while IFS='|' read -r session kind title; do
        titles[$session]=$title
        kinds[$session]=$kind
    done < <(awk -v fmt="$FORMAT" '
        FNR == 1 { ok = 0; s = ""; c = ""; t = "" }
        FNR <= 2 && index($0, fmt) { ok = 1 }
        /^# session: / { s = substr($0, 12) }
        /^# category: / { c = substr($0, 13) }
        /^# title: / { t = substr($0, 10) }
        !/^#/ { if (ok && s != "") print s "|" c "|" t; nextfile }
    ' "$LAUNCH"/*/*.sh 2>/dev/null)
}

load_live() {
    local name
    live=()
    while IFS= read -r name; do
        live[$name]=1
    done < <(tmux -L "$SOCK" list-sessions -F '#{session_name}' 2>/dev/null)
}

# When the agent in session $1 last rang, as epoch seconds, or nothing. A bell
# stays marked until the session prints again (someone answered it, here, in
# the app or on the desktop; $2 is its last activity) or it is attached from
# here.
rang_at() {
    local name=$1 activity=$2 at
    [[ -e $RANG/$name ]] || return 0
    at=$(stat -c %Y "$RANG/$name")
    if ((activity > at + 2)); then
        rm -f "$RANG/$name"
        return 0
    fi
    printf '%s' "$at"
}

draw() {
    local now id name path attached activity proc project last="" mark open rang
    now=$(date +%s)
    ids=() names=()
    load_titles
    printf '%sTuxFlow%s  %s%s%s\n\n' "$B" "$O" "$D" "$(date +%H:%M)" "$O"
    local created host title cols
    cols=$(tput cols 2>/dev/null) || cols=80
    while IFS='|' read -r id name path attached activity created host title; do
        [[ $name == tf-* && ${kinds[$name]:-} == agent ]] || continue
        proc=${titles[$name]:-}
        if [[ -z $proc ]]; then
            proc=${name#tf-}
            proc=${proc%-*}
        fi
        project=${path##*/}
        if [[ $project != "$last" ]]; then
            printf '%s%s%s\n' "$Y" "$project" "$O"
            last=$project
        fi
        ids+=("$id")
        names+=("$name")
        rang=$(rang_at "$name" "$activity")
        if [[ -n $rang ]]; then
            mark="${Y}◆ rang $(ago $((now - rang)))${O}"
        elif ((now - activity < WORKING_SECS)); then
            mark="${G}● working${O}"
        else
            mark="${D}○ $(ago $((now - activity)))${O}"
        fi
        open=""
        ((attached > 0)) && open=" ${D}· open${O}"
        printf ' %s%2d%s  %-18s %s%s\n' "$B" "${#ids[@]}" "$O" "$proc" "$mark" "$open"
        # What the agent is on: Claude Code titles its terminal with a summary
        # of the conversation behind a status glyph (✳ idle, a spinner while
        # working), and tmux keeps it per pane. A pane nobody titled reports
        # the hostname. One line, cut to the screen, so it never wraps.
        title=${title##+([![:alnum:]])}
        if [[ -n $title && $title != "$host"* ]]; then
            printf '     %s%s%s\n' "$D" "${title:0:cols-6}" "$O"
        fi
    done < <(tmux -L "$SOCK" list-sessions -F "$FMT" 2>/dev/null | sort -t'|' -k3,3 -k2,2)
    if ((${#ids[@]} == 0)); then
        printf '%sNo agents running.%s\n' "$D" "$O"
    fi
    local m live_names=" ${names[*]} "
    for m in "$RANG"/*; do
        [[ -e $m && $live_names != *" ${m##*/} "* ]] && rm -f "$m"
    done
    stamp
}

# One choice: a single keypress when it fits in one digit, else a line.
choose() {
    local count=$1 key
    if ((count <= 9)); then
        read -rsn1 key
    else
        read -r key
    fi
    printf '%s' "$key"
}

# Start or reattach one process from its launch file, then report how it
# ended if it did: the script replays a finished run's output on exit, and
# clearing the screen straight away would throw that away.
run_launch() {
    local file=$1 session rc
    session=$(header "$file" session)
    rm -f "$RANG/$session"
    cls
    prime
    "${SHELL:-/bin/sh}" "$file"
    rc=$?
    if ! tmux -L "$SOCK" has-session -t "=$session" 2>/dev/null; then
        printf '\n%s%s exited (code %s). Press a key.%s' "$D" "$(header "$file" title)" "$rc" "$O"
        read -rsn1 _
    fi
}

# Which launch file starts the stopped agent of "$1": its own for a new
# conversation, or a twin the desktop wrote beside it (continue the last
# conversation / the agent's own chooser). Asks only when a twin exists.
# Sets `chosen`; fails when the user backs out.
pick_conversation() {
    local file=$1 title=$2 base key resume pick
    base=${file%.sh}
    chosen=$file
    [[ -f $base.resume ]] && resume=$base.resume
    [[ -f $base.pick ]] && pick=$base.pick
    [[ -n ${resume:-}${pick:-} ]] || return 0
    while true; do
        cls
        printf '%s%s%s\n\n' "$B" "$title" "$O"
        printf ' %sEnter%s  new conversation\n' "$B" "$O"
        [[ -n ${resume:-} ]] && printf ' %s    c%s  continue the last one\n' "$B" "$O"
        [[ -n ${pick:-} ]] && printf ' %s    p%s  pick an earlier one\n' "$B" "$O"
        printf ' %s    b%s  back\n> ' "$B" "$O"
        read -rsn1 key || return 1
        case $key in
            "") return 0 ;;
            b | B | d | D) return 1 ;;
            c | C) [[ -n ${resume:-} ]] && { chosen=$resume; return 0; } ;;
            p | P) [[ -n ${pick:-} ]] && { chosen=$pick; return 0; } ;;
        esac
    done
}

# Pick a process of one project. Fails when the user backs out, so the
# caller can show its list again; succeeds once something was started.
# Back is b on every screen, and d as well: it is what leaves a session
# (Ctrl+b d), so it is the key a thumb goes to.
pick_process() {
    local dir=$1 project files=() f n key title session mark chosen
    project=$(header "$dir/project" project)
    while IFS='|' read -r f _; do
        files+=("$f")
    done < <(agent_files "$dir"/*.sh)
    while true; do
        load_live
        cls
        printf '%s%s%s  %s%s%s\n\n' "$Y" "$project" "$O" "$D" "$(header "$dir/project" dir)" "$O"
        n=0
        for f in "${files[@]}"; do
            n=$((n + 1))
            title=$(header "$f" title)
            session=$(header "$f" session)
            if [[ -n ${live[$session]:-} ]]; then
                mark="${G}● running${O}"
            else
                mark="${D}○ stopped${O}"
            fi
            printf ' %s%2d%s  %-18s %s\n' "$B" "$n" "$O" "$title" "$mark"
        done
        ((n == 0)) && printf '%sNo agents in this project.%s\n' "$D" "$O"
        printf '\n%snumber%s start or attach  %sb%s back\n' "$B" "$O" "$B" "$O"
        printf '%sinside a session: Ctrl+b, then d = back to the list%s\n> ' "$D" "$O"
        key=$(choose "$n")
        case $key in
            b | B | d | D | "") return 1 ;;
        esac
        if [[ $key =~ ^[0-9]+$ ]] && ((key >= 1 && key <= n)); then
            f=${files[key - 1]}
            # A running agent is attached to as it is; only a start has a
            # conversation to choose.
            chosen=$f
            if [[ -z ${live[$(header "$f" session)]:-} ]]; then
                pick_conversation "$f" "$(header "$f" title)" || continue
            fi
            run_launch "$chosen"
            return 0
        fi
    done
}

# Pick a project: running ones first, then by name. Typing text filters.
pick_project() {
    local filter="" dirs=() names=() d name running f session lines key i n
    local -A agents=() up=()
    while true; do
        load_live
        agents=() up=()
        while IFS='|' read -r f session _; do
            d=${f%/*}
            agents[$d]=$((${agents[$d]:-0} + 1))
            [[ -n ${live[$session]:-} ]] && up[$d]=$((${up[$d]:-0} + 1))
        done < <(agent_files "$LAUNCH"/*/*.sh)
        lines=()
        for d in "${!agents[@]}"; do
            [[ -f $d/project ]] && known "$d/project" || continue
            name=$(header "$d/project" project)
            [[ -z $filter || ${name,,} == *"${filter,,}"* ]] || continue
            running=${up[$d]:-0}
            # Sort key: running projects first, then alphabetical.
            lines+=("$((running > 0 ? 0 : 1))|$name|$running|$d")
        done
        dirs=() names=()
        cls
        printf '%sStart an agent%s%s\n\n' "$B" "$O" "${filter:+  ${D}matching \"$filter\"${O}}"
        n=0
        while IFS='|' read -r _ name running d; do
            [[ -n $d ]] || continue
            n=$((n + 1))
            dirs+=("$d")
            names+=("$name")
            if ((running > 0)); then
                printf ' %s%2d%s  %s  %s%s running%s\n' "$B" "$n" "$O" "$name" "$G" "$running" "$O"
            else
                printf ' %s%2d%s  %s\n' "$B" "$n" "$O" "$name"
            fi
        done < <(printf '%s\n' "${lines[@]}" | sort -t'|' -k1,1n -k2,2f)
        if ((n == 0)); then
            if [[ -n $filter ]]; then
                printf '%sNo project matches "%s".%s\n' "$D" "$filter" "$O"
            else
                printf '%sNo agents in any launch list yet. Open the project in TuxFlow on the desktop once.%s\n' "$D" "$O"
            fi
        fi
        if ((n == 1)) && [[ -n $filter ]]; then
            # Backing out of the only match drops the filter with it, or
            # the list would walk straight back in.
            pick_process "${dirs[0]}" && return
            filter=""
            continue
        fi
        printf '\n%snumber%s pick  %stext%s filter  %sb%s back\n> ' "$B" "$O" "$B" "$O" "$B" "$O"
        read -r key
        if [[ -z $key || $key == [bBdD] ]]; then
            [[ -n $filter ]] && { filter=""; continue; }
            return
        elif [[ $key =~ ^[0-9]+$ ]] && ((key >= 1 && key <= n)); then
            pick_process "${dirs[key - 1]}" && return
        else
            filter=$key
        fi
    done
}

# ---------------------------------------------------------------------------
# The app's half. The Android app runs these over ssh:
#
#   --json                         every agent in the launch lists, running
#                                  or stopped, as one JSON object
#   --attach <session id>          attach this terminal to a running agent
#   --start <file> [new|resume|pick]
#                                  start a stopped agent from its launch file
#                                  (<file> as --json names it), or one of its
#                                  twins; attaches like ▶ on the desktop would
#   --start <file> task <task id>  the same, a new conversation on a task of
#                                  the host's schedule: only its id travels,
#                                  the text is tuxflow-host's. Refused while
#                                  the agent runs, where a start would attach
#                                  and the task be lost (--send hands it
#                                  over). Offered per agent, as --json's
#                                  "task"
#   --watch [delay]                stay connected for alerts: --json's line
#                                  now, again whenever the agents whose bell
#                                  has gone unanswered for <delay> seconds
#                                  (default 30) change, and every
#                                  WATCH_BEAT seconds regardless, so the app
#                                  can tell a live connection from a dead one
#   --peek <session id> [lines]    the last <lines> (default 20, at most
#                                  PEEK_MAX) non-blank lines of the agent's
#                                  screen as plain text: what a quick reply
#                                  answers, shown before it is sent
#   --send <session id> keys|text  a quick reply, read from stdin: `keys` is
#                                  up to 8 of the key names SEND_KEYS allows
#                                  (a menu choice, Escape), `text` up to
#                                  SEND_MAX bytes typed as one bracketed
#                                  paste and then Enter. Answers the bell.
#   --upload <session id> png|jpg  an image from the phone, read from stdin
#                                  (at most UPLOAD_MAX bytes): saved under
#                                  $TMPDIR (/tmp) as .tuxflow-img-*, the
#                                  name the desktop's pastes use, and its
#                                  path pasted into the agent's input (no
#                                  Enter), which Claude Code and Codex
#                                  take as an attachment. Prints the path.
#   --icon <project>               the project's icon.png, as the bytes on
#                                  stdout: the desktop's rendering of its
#                                  avatar (launch.rs), named in --json as
#                                  each agent's "icon" (its hash). <project>
#                                  is the directory --json's "file" starts
#                                  with
#   --state [generation]           the host's own TuxFlow data (tasks), as
#                                  `tuxflow-host get --prompts` prints it:
#                                  nothing when it has not moved past
#                                  <generation>. Listed in "can" as "tasks"
#                                  only where the desktop installed
#                                  tuxflow-host
#   --apply                        task changes, {"ops":[…]} on stdin (at
#                                  most APPLY_MAX bytes), handed to
#                                  `tuxflow-host apply --tasks-only`: all of
#                                  them or none, and only changes to tasks.
#                                  Prints the new state
#   --serve                        for a key's forced command: the modes
#                                  above as $SSH_ORIGINAL_COMMAND, the
#                                  interactive picker when there is none, and
#                                  nothing else at all
#
# --json carries APP_PROTOCOL, the version of its SHAPE: bump it only for a
# change an app that knows the old shape would misread, and the app's
# AgentList.PROTOCOL with it. A new mode is not such a change: it joins
# APP_CAN, which --json lists as "can", and the app offers a feature only
# where the server can do it. So a newer app works against an older server
# (and the other way round) instead of refusing it, and a phone feature
# appears once the server's TuxFlow has the mode it needs.
APP_PROTOCOL=3
APP_CAN=(attach start watch peek send upload icon)
WATCH_TICK=${TUXFLOW_WATCH_TICK:-2}
WATCH_BEAT=60
PEEK_MAX=60
SEND_MAX=4096
UPLOAD_MAX=$((20 * 1024 * 1024))
APPLY_MAX=$((256 * 1024))
# The host's own data, kept by the binary the desktop installs beside us
# (core remote/host_store.rs). Absent on hosts it cannot run on.
HOST_BIN=${TUXFLOW_HOST_BIN:-$HOME/.local/bin/tuxflow-host}
SEND_KEYS='^([0-9]|Escape|Enter|Up|Down|Left|Right|Tab|BTab|Space|y|n)$'

# $1 as a JSON string, into REPLY: no subshell, since --json quotes some
# 300 values and each $(...) is a fork (about 3 s on a small server).
json_q() {
    local s=$1
    s=${s//\\/\\\\}
    s=${s//\"/\\\"}
    s=${s//$'\n'/\\n}
    s=${s//$'\t'/\\t}
    s=${s//[$'\x01'-$'\x1f']/}
    REPLY="\"$s\""
}

emit_json() {
    local now f d session title rang sep="" can line n=0 resume pick task
    local id name path attached activity created host summary pn pd pi at
    local -A sid=() sact=() satt=() ssum=() smade=() turn=() pname=() pdir=() picon=() rank=()
    # Not one fork per agent: the app waits for this on every start, and a
    # fork costs milliseconds on a small server. tmux, two awk passes over
    # the files and nothing else.
    printf -v now '%(%s)T' -1
    # Where the desktop's sidebar shows each project (launch.rs
    # order_script), handed on as "rank" so the app lists them that way.
    if known "$LAUNCH/order"; then
        while IFS= read -r line; do
            [[ -z $line || $line == \#* ]] && continue
            rank[$LAUNCH/$line]=$n
            n=$((n + 1))
        done <"$LAUNCH/order"
    fi
    while IFS='|' read -r d pn pd pi; do
        pname[$d]=$pn
        pdir[$d]=$pd
        # Named only while the file is there to fetch.
        [[ -n $pi && -f $d/icon.png ]] && picon[$d]=$pi
    done < <(project_files "$LAUNCH"/*/project)
    while IFS='|' read -r id name path attached activity created host summary; do
        sid[$name]=$id
        sact[$name]=$activity
        satt[$name]=$attached
        smade[$name]=$created
        # Same reading of the pane title as the picker's list: Claude Code's
        # conversation summary behind a status glyph; an untitled pane
        # reports the hostname and means nothing.
        summary=${summary##+([![:alnum:]])}
        [[ $summary == "$host"* ]] && summary=""
        ssum[$name]=$summary
    done < <(tmux -L "$SOCK" list-sessions -F "$FMT" 2>/dev/null)
    # How each agent's last turn ended, as its own hooks left it here
    # (tuxflow_model::agent_turn has the rules). Not an earlier run's, and a
    # dialog ("blocked") is answered once the agent has printed since, which
    # is how rang_at judges a bell.
    while IFS=$'\t' read -r name at line; do
        [[ -n ${sact[$name]:-} && $at =~ ^[0-9]+$ && $line == "{"* ]] || continue
        ((at >= smade[$name])) || continue
        [[ $line == *'"blocked":true}' ]] && ((sact[$name] > at + 2)) && continue
        turn[$name]=$line
    done < <([[ -x $HOST_BIN ]] && "$HOST_BIN" agents 2>/dev/null)
    printf -v can '"%s",' "${APP_CAN[@]}"
    [[ -x $HOST_BIN ]] && can+='"tasks",'
    printf '{"protocol":%d,"can":[%s],"now":%d,"agents":[' "$APP_PROTOCOL" "${can%,}" "$now"
    while IFS='|' read -r f session title; do
        d=${f%/*}
        [[ -n ${pname[$d]:-} ]] || continue
        printf '%s{' "$sep"
        json_q "${f#"$LAUNCH"/}"; printf '"file":%s' "$REPLY"
        json_q "${pname[$d]}"; printf ',"project":%s' "$REPLY"
        json_q "${pdir[$d]}"; printf ',"dir":%s' "$REPLY"
        json_q "$title"; printf ',"title":%s' "$REPLY"
        json_q "$session"; printf ',"session":%s' "$REPLY"
        rang=""
        if [[ -n ${sid[$session]:-} ]]; then
            # A fork only for a bell not yet answered, which is rare.
            [[ -e $RANG/$session ]] && rang=$(rang_at "$session" "${sact[$session]}")
            json_q "${sid[$session]}"
            printf ',"running":true,"id":%s,"activity":%d,"attached":%d' "$REPLY" "${sact[$session]}" "${satt[$session]}"
            json_q "${ssum[$session]}"; printf ',"summary":%s' "$REPLY"
            [[ -n ${turn[$session]:-} ]] && printf ',"turn":%s' "${turn[$session]}"
        else
            printf ',"running":false'
        fi
        [[ -n ${rank[$d]+x} ]] && printf ',"rank":%d' "${rank[$d]}"
        [[ -n ${picon[$d]:-} ]] && { json_q "${picon[$d]}"; printf ',"icon":%s' "$REPLY"; }
        resume=false pick=false task=false
        [[ -f ${f%.sh}.resume ]] && resume=true
        [[ -f ${f%.sh}.pick ]] && pick=true
        [[ -f ${f%.sh}.task && -x $HOST_BIN ]] && task=true
        printf ',"rang":%d,"resume":%s,"pick":%s,"task":%s}' "${rang:-0}" "$resume" "$pick" "$task"
        sep=,
    done < <(agent_files "$LAUNCH"/*/*.sh)
    printf ']}\n'
}

app_fail() {
    echo "tuxflow-agents: $1" >&2
    exit "${2:-2}"
}

app_attach() {
    local id=$1 name
    [[ $id =~ ^\$[0-9]+$ ]] || app_fail "not a session id: $id"
    name=$(tmux -L "$SOCK" display-message -p -t "$id" '#{session_name}' 2>/dev/null) ||
        app_fail "that session just ended" 3
    rm -f "$RANG/$name"
    prime
    # -u: the app's ssh sends no locale and a host sets none for it, and
    # tmux then draws every glyph past ASCII (emoji, ❯) as "_".
    exec tmux -u -L "$SOCK" attach -t "$id"
}

# The session a quick reply or a peek is for, by the id --json handed out.
# Prints its name; fails as --attach does when it has gone.
app_session() {
    [[ $1 =~ ^\$[0-9]+$ ]] || app_fail "not a session id: $1"
    tmux -L "$SOCK" display-message -p -t "$1" '#{session_name}' 2>/dev/null ||
        app_fail "that session just ended" 3
}

app_peek() {
    local id=$1 lines=${2:-20}
    app_session "$id" >/dev/null
    [[ $lines =~ ^[0-9]+$ ]] && ((lines >= 1 && lines <= PEEK_MAX)) || app_fail "not a line count: $lines"
    # The visible screen, wrapped lines joined, trailing blanks dropped: a
    # TUI pads its frame with them and they would push the question out.
    tmux -L "$SOCK" capture-pane -p -J -t "$id" | sed 's/[[:space:]]*$//' | grep -v '^$' | tail -n "$lines"
}

# Typed into the agent's pane by tmux itself, so no client attaches and the
# window keeps the size the desktop gave it. Text goes as one bracketed paste
# (where the agent asked for those), so a line break in it is part of the
# reply rather than an Enter halfway through; the Enter after it is its own
# key a moment later, as the desktop's composer sends it.
app_send() {
    local id=$1 how=$2 name payload k buffer=tuxflow-reply-$$
    local -a keys
    name=$(app_session "$id") || exit
    payload=$(head -c $((SEND_MAX + 1)))
    (($(printf '%s' "$payload" | wc -c) <= SEND_MAX)) || app_fail "a reply of at most $SEND_MAX bytes"
    case $how in
        keys)
            read -r -a keys <<<"$payload"
            ((${#keys[@]} >= 1 && ${#keys[@]} <= 8)) || app_fail "1 to 8 keys, not ${#keys[@]}"
            for k in "${keys[@]}"; do
                [[ $k =~ $SEND_KEYS ]] || app_fail "not a key a reply sends: $k"
            done
            tmux -L "$SOCK" send-keys -t "$id" "${keys[@]}" || app_fail "the keys did not reach $name" 3
            ;;
        text)
            [[ $payload == *[![:space:]]* ]] || app_fail "nothing to send"
            printf '%s' "$payload" | tmux -L "$SOCK" load-buffer -b "$buffer" - &&
                tmux -L "$SOCK" paste-buffer -p -d -b "$buffer" -t "$id" ||
                app_fail "the reply did not reach $name" 3
            sleep 0.1
            tmux -L "$SOCK" send-keys -t "$id" Enter
            ;;
        *) app_fail "send how? keys or text, not $how" ;;
    esac
    rm -f "$RANG/$name"
    exit 0
}

app_upload() {
    local id=$1 ext=$2 name path size buffer=tuxflow-upload-$$
    name=$(app_session "$id") || exit
    [[ $ext =~ ^(png|jpg)$ ]] || app_fail "an image as png or jpg, not $ext"
    path=${TMPDIR:-/tmp}/.tuxflow-img-$(date +%s%N)-$$.$ext
    (umask 077 && head -c $((UPLOAD_MAX + 1)) >"$path") || app_fail "the server could not save the image"
    size=$(wc -c <"$path")
    if ((size == 0 || size > UPLOAD_MAX)); then
        rm -f "$path"
        ((size == 0)) && app_fail "no image arrived"
        app_fail "an image of at most $((UPLOAD_MAX / 1048576)) MB"
    fi
    # Pasted, not typed: the agent sees one paste of a path, as from a drop.
    printf '%s ' "$path" | tmux -L "$SOCK" load-buffer -b "$buffer" - &&
        tmux -L "$SOCK" paste-buffer -p -d -b "$buffer" -t "$id" ||
        { rm -f "$path"; app_fail "the image did not reach $name" 3; }
    printf '%s\n' "$path"
    exit 0
}

app_state() {
    local since=${1:-}
    [[ -x $HOST_BIN ]] || app_fail "this server keeps no tasks: open its projects in TuxFlow on a desktop first" 3
    if [[ -n $since ]]; then
        [[ $since =~ ^[0-9]+$ ]] || app_fail "not a generation: $since"
        exec "$HOST_BIN" get --prompts --since "$since"
    fi
    exec "$HOST_BIN" get --prompts
}

app_apply() {
    # Bytes, not characters, for the length check.
    local ops LC_ALL=C
    [[ -x $HOST_BIN ]] || app_fail "this server keeps no tasks: open its projects in TuxFlow on a desktop first" 3
    ops=$(head -c $((APPLY_MAX + 1)))
    ((${#ops} <= APPLY_MAX)) || app_fail "at most $((APPLY_MAX / 1024)) KB of changes"
    # What may change is the binary's rule (Op::for_phone), not a second
    # copy of it in shell.
    printf '%s' "$ops" | "$HOST_BIN" apply --tasks-only
    exit
}

app_icon() {
    local dir=$1
    # A name --json handed out (launch.rs project_dir_name), never a path.
    [[ $dir =~ ^[0-9a-f]{16}$ ]] || app_fail "not a project: $dir"
    known "$LAUNCH/$dir/project" && [[ -f $LAUNCH/$dir/icon.png ]] ||
        app_fail "that project has no icon" 3
    cat "$LAUNCH/$dir/icon.png"
    exit 0
}

app_start() {
    local key=$1 how=${2:-new} task=${3:-} file session
    # A name --json handed out: <project dir>/<file>.sh, never a path that
    # could step outside the launch lists.
    [[ $key =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+\.sh$ && $key != *..* ]] ||
        app_fail "not a launch file: $key"
    file=$LAUNCH/$key
    [[ -f $file ]] && known "$file" && [[ $(header "$file" category) == agent ]] ||
        app_fail "no such agent: $key" 3
    case $how in
        new) ;;
        resume | pick | task) file=${file%.sh}.$how ;;
        *) app_fail "start how? new, resume, pick or task, not $how" ;;
    esac
    [[ -f $file ]] || app_fail "this agent has no $how" 3
    session=$(header "$file" session)
    if [[ $how == task ]]; then
        [[ $task =~ ^[A-Za-z0-9_]+$ ]] || app_fail "not a task: $task"
        [[ -x $HOST_BIN ]] || app_fail "this server keeps no tasks" 3
        tmux -L "$SOCK" has-session -t "=$session" 2>/dev/null &&
            app_fail "this agent is running already: hand it the task instead" 3
        mkdir -p "$TASKS"
        # The binary says why itself when it has no such task.
        (umask 077 && "$HOST_BIN" prompt "$task" >"$TASKS/$session") || exit 3
    fi
    rm -f "$RANG/$session"
    prime
    exec "${SHELL:-/bin/sh}" "$file"
}

# Sessions whose bell has gone unanswered for $1 seconds, as "name:rang-at "
# words: what an alert is, and what --watch compares between ticks. Asking
# rang_at also clears what was answered, as --json's reading of it does.
due_alerts() {
    local delay=$1 now id name path attached activity created host summary at
    now=$(date +%s)
    while IFS='|' read -r id name path attached activity created host summary; do
        [[ -e $RANG/$name ]] || continue
        at=$(rang_at "$name" "$activity")
        [[ -n $at ]] && ((now - at >= delay)) && printf '%s:%s ' "$name" "$at"
    done < <(tmux -L "$SOCK" list-sessions -F "$FMT" 2>/dev/null)
}

# Until the connection drops: a write to a closed ssh channel ends the loop
# with SIGPIPE. Each heartbeat re-primes, so the bell hook comes back after a
# tmux server restart while a phone is listening, even if no picker runs.
app_watch() {
    local delay=${1:-30} due last=- beat=0 now
    [[ $delay =~ ^[0-9]+$ ]] && ((delay <= 3600)) || app_fail "not a delay in seconds: $delay"
    while true; do
        now=$(date +%s)
        due=$(due_alerts "$delay")
        if ((now - beat >= WATCH_BEAT)); then
            prime
            beat=$now
            last=-
        fi
        if [[ $due != "$last" ]]; then
            emit_json
            last=$due
        fi
        sleep "$WATCH_TICK"
    done
}

# The forced command of a key that may reach agents and nothing else:
# command="~/.local/bin/tuxflow-agents --serve" in authorized_keys. sshd hands
# the client's command over unparsed; it is split on whitespace here and never
# run, only matched against the modes above.
app_serve() {
    local -a argv
    local i
    [[ -n ${SSH_ORIGINAL_COMMAND:-} ]] || return 0
    read -r -a argv <<<"$SSH_ORIGINAL_COMMAND"
    # The app single-quotes what a login shell would expand ('$3', a session
    # id), since the same command must also work through a key whose forced
    # command hands it to `bash -lc`. Undo exactly that and nothing more.
    for i in "${!argv[@]}"; do
        [[ ${argv[i]} =~ ^\'([^\']*)\'$ ]] && argv[i]=${BASH_REMATCH[1]}
    done
    [[ ${argv[0]##*/} == tuxflow-agents ]] && argv=("${argv[@]:1}")
    case "${argv[0]:-}|${#argv[@]}" in
        --json\|1) emit_json; exit 0 ;;
        --list\|1) draw; exit 0 ;;
        --attach\|2) app_attach "${argv[1]}" ;;
        --start\|2 | --start\|3 | --start\|4) app_start "${argv[1]}" "${argv[2]:-new}" "${argv[3]:-}" ;;
        --watch\|1 | --watch\|2) app_watch "${argv[1]:-30}" ;;
        --peek\|2) app_peek "${argv[1]}"; exit 0 ;;
        --peek\|3) app_peek "${argv[1]}" "${argv[2]}"; exit 0 ;;
        --send\|3) app_send "${argv[1]}" "${argv[2]}" ;;
        --upload\|3) app_upload "${argv[1]}" "${argv[2]}" ;;
        --icon\|2) app_icon "${argv[1]}" ;;
        --state\|1) app_state ;;
        --state\|2) app_state "${argv[1]}" ;;
        --apply\|1) app_apply ;;
    esac
    app_fail "this key may only run tuxflow-agents --json, --attach, --start, --watch, --peek, --send, --upload, --icon, --state or --apply" 126
}

case ${1:-} in
    --json) emit_json; exit 0 ;;
    --attach) app_attach "${2:?session id}" ;;
    --start) app_start "${2:?launch file}" "${3:-new}" "${4:-}" ;;
    --watch) app_watch "${2:-30}" ;;
    --peek) app_peek "${2:?session id}" "${3:-20}"; exit 0 ;;
    --send) app_send "${2:?session id}" "${3:?keys or text}" ;;
    --upload) app_upload "${2:?session id}" "${3:?png or jpg}" ;;
    --icon) app_icon "${2:?project}" ;;
    --state) app_state "${2:-}" ;;
    --apply) app_apply ;;
    --serve) app_serve ;;
esac

if [[ ${1:-} == --list ]]; then
    draw
    exit 0
fi

if [[ ${1:-} == --bell ]]; then
    ring "${2:?session}"
    exit 0
fi

if [[ -n ${TMUX:-} ]]; then
    echo "tuxflow-agents: already inside tmux — detach first, then run it again." >&2
    exit 1
fi

register
msg=""
while true; do
    prime
    cls
    draw
    [[ -n $msg ]] && printf '\n%s%s%s\n' "$R" "$msg" "$O"
    msg=""
    printf '\n%snumber%s attach  %sn%s new  %sr%s refresh  %sq%s quit\n' \
        "$B" "$O" "$B" "$O" "$B" "$O" "$B" "$O"
    printf '%sinside a session: Ctrl+b, then d = back here%s\n> ' "$D" "$O"
    key=""
    wait_until=$((SECONDS + REFRESH_SECS))
    if ((${#ids[@]} <= 9)); then
        # One keypress, no Enter. Waits in 1 s slices so a bell in any
        # session redraws the list at once, otherwise every REFRESH_SECS.
        # (A trapped signal can't cut a read short: bash resumes it.)
        until ((SECONDS >= wait_until)) || bell_since_draw; do
            read -rsn1 -t 1 key && break
        done
    else
        # Two-digit numbers need Enter; no timeout, or a redraw would
        # throw away a half-typed choice.
        read -r key
    fi
    case $key in
        q | Q) cls; exit 0 ;;
        n | N) pick_project; continue ;;
        "" | r | R) continue ;;
    esac
    if [[ $key =~ ^[0-9]+$ ]] && ((key >= 1 && key <= ${#ids[@]})); then
        # Target the session id, not the name: names are reused across runs.
        rm -f "$RANG/${names[key - 1]}"
        prime
        tmux -u -L "$SOCK" attach -t "${ids[key - 1]}" 2>/dev/null ||
            msg="That session just ended."
    else
        msg="No session $key."
    fi
done
