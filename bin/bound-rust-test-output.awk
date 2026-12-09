# A slow SQLx statement can include the entire generated catalogue on one line.
# Keep its opening diagnostic and trailer, together with every later line.
length($0) > 4000 {
    omitted = length($0) - 3000
    printf "%s [omitted %d characters from this diagnostic line] %s\n", \
        substr($0, 1, 2000), omitted, substr($0, length($0) - 999)
    fflush()
    next
}
{ print; fflush() }
