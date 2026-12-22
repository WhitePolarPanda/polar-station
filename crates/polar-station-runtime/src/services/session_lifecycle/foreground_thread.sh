# Read the foreground agent invocation on the target. Never print command lines.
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
