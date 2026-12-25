insert into tickets (id, status) select id + 100, status from tickets where status = :s returning id
