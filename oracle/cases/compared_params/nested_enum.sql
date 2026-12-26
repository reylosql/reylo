select id from tickets where not (status = :s or (note is null and was = :w))
