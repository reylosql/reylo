select id from payments where id in (select id from payments where status = :s)
