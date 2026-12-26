select id from payments where coalesce(was, 'none') = :s
