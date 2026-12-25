select id from tickets where id in (select id from tickets where status = :s)
