select p.id from tickets p where exists (select 1 from tickets q where q.id = p.id and p.status = :s)
