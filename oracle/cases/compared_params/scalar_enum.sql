select id from tickets where (select status from tickets where id = 1) = :s
