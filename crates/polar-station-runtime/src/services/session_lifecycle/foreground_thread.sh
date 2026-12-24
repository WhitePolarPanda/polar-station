# Read the foreground agent invocation on the target. Never print command lines.
# Native Claude on Darwin can expose a version in both tmux and ucomm.
# Station execs it directly. Only the selected pane leaders can qualify.
if [ "$station_agent" = claude ] && [ -n "$station_native" ]; then
    LC_ALL=C ps -ww -p "$station_pids" -o pid=,pgid=,tpgid=,ucomm=,args= 2>/dev/null |
    awk '
    BEGIN {
        n=split(ENVIRON["station_native"], rows, " ")
        for (i=1; i<=n; i++) {
            split(rows[i], item, ":")
            version[item[1]]=item[2]
            original[item[1]]=item[3]
        }
    }
    NF==7 && ($1 in version) && $1==$2 && $2==$3 && $4==version[$1] &&
    $5 ~ /(^|\/)claude$/ && ($6=="--resume" || $6=="--session-id") {
        print $1, ($7==original[$1] ? "exact" : "different")
    }'
    exit
fi
LC_ALL=C ps -ww -t "$station_tty" -o pgid=,tpgid=,ucomm=,args= 2>/dev/null |
awk '
ENVIRON["station_agent"] == "claude" {
    if ($1 == $2 && $3 ~ /(^|\/)claude$/) {
        count++
        if (NF == 6 && $4 ~ /(^|\/)claude$/ && ($5 == "--resume" || $5 == "--session-id")) {
            resume++
            arg=$6
        }
    }
    next
}
$1 == $2 && $3 ~ /(^|\/)codex(-[[:alnum:]_-]+)?$/ {
    count++
    for (i=5; i<=NF; i++) {
        if ($i == "--remote") { remotes++; remote=$(++i) }
        else if ($i ~ /^--remote=/) { remotes++; remote=substr($i,10) }
        else if ($i == "resume") {
            resume++
            arg=$(++i)
        }
    }
}
END {
    if (count!=1 || resume!=1 || arg=="") exit
    if (ENVIRON["station_exact_remote"]=="true" && (remotes!=1 || remote=="")) exit
    if (remote!="" && remote!=ENVIRON["station_socket"]) printf "different"
    else if (ENVIRON["station_agent"] == "codex" && arg=="--last") printf "last"
    else if (arg==ENVIRON["station_thread"]) printf "exact"
    else printf "different"
}'
