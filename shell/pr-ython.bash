# Source this file in Bash to route Python commands through pr-ython.
pr_python() {
    local interpreter=$1
    shift
    if [[ -v PR_YTHON_EXPLAIN || -v PR_YTHON_CPYTHON ||
          ( $# == 1 && $1 == --cpython-path ) ]]; then
        command pr-ython --as "$interpreter" "$@"
    elif [[ ! -v PR_YTHON_DISABLE && ! -v FASTPYTHON_DISABLE ]] &&
         [[ ( $# -ge 2 && $1 == -c ) || ( $# -ge 1 && $1 == *.py && $1 != -* ) ]]; then
        command pr-ython --as "$interpreter" "$@"
    else
        command "$interpreter" "$@"
    fi
}

alias python='pr_python python'
alias python3='pr_python python3'
