select id from payments where not (status = :s or (note is null and was = :w))
