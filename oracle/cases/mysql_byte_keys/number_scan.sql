select id from words ignore index (n) where n = unhex(hex(:n))
