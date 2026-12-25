select id from words ignore index (pad) where pad = unhex(:x)
