select p.id, l.n from tickets p, lateral (select count(*) as n from tickets q where q.status = :s and q.id <= p.id) l
