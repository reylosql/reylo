select p.id from payments p where exists (select 1 from payments q where q.id = p.id and p.status = :s)
