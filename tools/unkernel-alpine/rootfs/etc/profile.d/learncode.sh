# learncode image (tools/unkernel-alpine): the environment of ../buildroot/build.sh's images
case ":$PATH:" in *:/usr/local/bin:*) ;; *) PATH="$PATH:/usr/local/bin" ;; esac
export PATH
# nano edits text files: git, crontab, sudoedit, less's v...
export EDITOR=nano VISUAL=nano
# UTF-8 everywhere
export LANG=${LANG:-C.UTF-8}
# the page's terminal is xterm.js: it shows 24-bit colour too
case "${TERM:-}" in xterm*) export COLORTERM=${COLORTERM:-truecolor} ;; esac
