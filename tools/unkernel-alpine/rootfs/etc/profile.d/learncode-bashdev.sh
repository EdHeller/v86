# shell-script development helpers (build.sh --bash-dev); interactive bash only
[ -n "$BASH_VERSION" ] || return 0
case $- in *i*) ;; *) return 0 ;; esac
export HISTSIZE=5000 HISTCONTROL=ignoreboth:erasedups HISTFILE=$HOME/.bash_history
export INPUTRC=/etc/inputrc LESS=-R PAGER=less
shopt -s histappend checkwinsize globstar extglob no_empty_cmd_completion
# "bash -x" / set -x traces show file:line and function
export PS4='+ ${BASH_SOURCE##*/}:${LINENO}${FUNCNAME:+ ${FUNCNAME}()}: '
alias ll='ls -lah --color=auto' ls='ls --color=auto' grep='grep --color=auto'
alias sc='shellcheck -x' fmt='shfmt -i 2 -ci -w'
# programmable completion (bash-completion), once per shell
if [ -z "${BASH_COMPLETION_VERSINFO:-}" ] && [ -r /usr/share/bash-completion/bash_completion ]; then
    . /usr/share/bash-completion/bash_completion
fi
# newscript NAME: a strict-mode script skeleton, made executable
newscript() {
    [ -n "$1" ] && [ ! -e "$1" ] || { echo "usage: newscript NEWFILE" >&2; return 1; }
    cat >"$1" <<'SKEL'
#!/usr/bin/env bash
set -Eeuo pipefail
trap 'echo "error: line $LINENO: $BASH_COMMAND" >&2' ERR
IFS=$'\n\t'

main() {
    echo "hello"
}

main "$@"
SKEL
    chmod +x "$1"; ${EDITOR:-nano} "$1"
}
