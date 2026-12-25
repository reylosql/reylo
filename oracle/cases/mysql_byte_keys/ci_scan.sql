select id from words ignore index (ci) where ci = unhex(:x)
