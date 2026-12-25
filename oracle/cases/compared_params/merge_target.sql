merge into logs l using (select id, status from payments) p on p.id = l.id when matched and l.status = :s then update set note = 'x'
