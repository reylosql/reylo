-- The bare kind, renamed away in the LATERAL subquery, is the null-extended users.kind, NOT NULL and CHECKed.
select c.kind from posts q left join users s on false cross join lateral (select kind from users u (a, b, e, k)) c
