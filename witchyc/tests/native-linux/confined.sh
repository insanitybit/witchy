#!/bin/sh
# What a program run through Exec reaches beyond its parent's grants.
cat /w/private.txt 2>/dev/null || echo unread
(echo x > /w/made.txt) 2>/dev/null && echo written || echo unwritten
socket() { perl -MSocket -e "socket(my \$s, $1, $2, 0) or exit 1" 2>/dev/null; }
if socket AF_INET SOCK_DGRAM; then echo udp; else echo no-udp; fi
if socket AF_INET SOCK_STREAM; then echo tcp; else echo no-tcp; fi
if socket AF_UNIX SOCK_STREAM; then echo local; else echo no-local; fi
