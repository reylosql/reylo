select id from payments where coalesce(was, 'open') = :s
