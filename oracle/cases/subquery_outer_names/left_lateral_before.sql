-- The bare name reads an earlier LEFT JOIN LATERAL's column, NULL where it matched no row.
select c2.name from posts q left join lateral (select v.name from users v where v.id = q.user_id and false) c1 on true cross join lateral (select name from users u (a, b)) c2
