# Source this file in Bash to route Python commands through pr-ython.
# It has to parse in the Bash 3.2 that macOS ships, which has no `[[ -v name ]]`.
pr_python() {
    local interpreter=$1
    shift
    if [[ -n ${PR_YTHON_EXPLAIN+x} || -n ${PR_YTHON_CPYTHON+x} ||
          ( $# == 1 && $1 == --cpython-path ) ]]; then
        command pr-ython --as "$interpreter" "$@"
    elif [[ -z ${PR_YTHON_DISABLE+x} && -z ${FASTPYTHON_DISABLE+x} ]] &&
         [[ ( $# -ge 2 && $1 == -c ) || ( $# -ge 1 && $1 == *.py && $1 != -* ) ]]; then
        command pr-ython --as "$interpreter" "$@"
    else
        command "$interpreter" "$@"
    fi
}

alias python='pr_python python'
alias python3='pr_python python3'
