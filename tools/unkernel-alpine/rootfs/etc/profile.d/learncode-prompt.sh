# the shell prompt: user@host:dir$ (# for root), with the exit status of a failed command first
# (build.sh --bash-dev); interactive bash only. ~/.bashrc reads it too, for shells that aren't login
# shells (sudo -s, bash). Sorted after unkernel's kw-prompt.sh, which sets ash's prompt.
[ -n "$BASH_VERSION" ] || return 0
case $- in *i*) ;; *) return 0 ;; esac
PS1='$(s=$?; [ $s -ne 0 ] && printf "[%s] " $s)\u@\h:\w\$ '
