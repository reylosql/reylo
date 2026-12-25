select id from words ignore index (bin) where bin = unhex(hex(:x))
