select id from tickets where coalesce(was, 'open') = :s
