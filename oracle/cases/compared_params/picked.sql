select id from payments where coalesce(was, status) = :s
