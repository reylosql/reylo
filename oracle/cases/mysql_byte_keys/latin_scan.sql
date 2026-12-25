select id from words ignore index (l1) where l1 = unhex(cast(:x as char))
