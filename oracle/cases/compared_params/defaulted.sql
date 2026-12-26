select id from payments where status = coalesce(:s, status)
