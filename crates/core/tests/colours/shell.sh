apt-get install -y "$pkg" "$(date +"%F" | tr -d '-')" # why
# <- text
#                   ^^^^ constant
#                            ^^^^ text
#                                                   ^ string
#                                                     ^^^^^ comment
cat <<EOF && echo ${HOME}
# <- text
#                 ^^^^^^^ constant
  if this $were code
# ^^ string
#         ^^^^^ constant
EOF
# <- string
if true; then exit 1; fi
# <- keyword
#                  ^ number
