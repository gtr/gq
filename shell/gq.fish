function gq --description 'Follow the selected worktree on exit'
    set -l destination (mktemp)
    or return 1
    set -lx GQ_CD_FILE $destination
    command gq $argv
    set -l result $status
    if test $result -eq 0; and test -s "$destination"
        cd -- (string collect < "$destination")
        set result $status
    end
    command rm -f -- "$destination"
    return $result
end
