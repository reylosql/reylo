merge into tickets p using (select id, status from tickets) q on q.id = p.id and p.note is null when matched and q.status = :s then update set note = 'x'
