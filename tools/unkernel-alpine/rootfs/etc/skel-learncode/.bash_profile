# login shells: /etc/profile has run /etc/profile.d/*.sh; the rest is ~/.bashrc's
[ -r ~/.bashrc ] && . ~/.bashrc
