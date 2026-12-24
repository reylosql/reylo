select id from bytes where id = unhex(replace(:value, '-', ''))
