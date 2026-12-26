select id from tickets where coalesce(was, status) = :s
