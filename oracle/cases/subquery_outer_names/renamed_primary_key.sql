-- The bare id, renamed away in the LATERAL subquery, is the null-extended nodes.id, a primary key.
select c.id from (select 1 as k) q left join nodes s on false cross join lateral (select id from nodes x (xid)) c
