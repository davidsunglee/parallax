#!/bin/sh
# The RUSTC_WRAPPER of the shared coverage build. A procedural macro runs only
# while a crate that uses it compiles, so a build that is reused would report the
# macro's lines unrun. This keeps the profile each compilation writes beside the
# crate it compiled, where the next compilation of that crate replaces it.
directory= name= suffix= previous=
for argument; do
    case $previous in
        --crate-name) name=$argument ;;
        --out-dir) directory=$argument ;;
    esac
    case $argument in
        extra-filename=*) suffix=${argument#extra-filename=} ;;
    esac
    previous=$argument
done
[ -n "$directory" ] || exec "$@"

profile=$directory/$name$suffix.profraw
LLVM_PROFILE_FILE=$profile.partial "$@"
status=$?
# Another class may be reading the profiles, so one is replaced whole.
if [ -f "$profile.partial" ]; then
    mv "$profile.partial" "$profile"
else
    rm -f "$profile"
fi
exit $status
