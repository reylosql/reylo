select id from bytes where id = unhex(cast(:value as text))
