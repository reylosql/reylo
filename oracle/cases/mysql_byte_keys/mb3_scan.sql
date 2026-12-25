select id from words ignore index (mb3) where mb3 = from_base64(cast(:x as char))
