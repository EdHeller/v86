# interactive shells that aren't login shells (sudo -s, bash): the same prompt and helpers
for f in /etc/profile.d/learncode.sh /etc/profile.d/learncode-prompt.sh /etc/profile.d/learncode-bashdev.sh; do
    [ -r "$f" ] && . "$f"
done
unset f
