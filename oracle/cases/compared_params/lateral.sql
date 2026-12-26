select p.id, l.n from payments p, lateral (select count(*) as n from payments q where q.status = :s and q.id <= p.id) l
