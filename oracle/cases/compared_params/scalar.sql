select id from payments where (select status from payments where id = 1) = :s
