-- The reported statement's shape: a WITH query, a UNION elsewhere, and a LATERAL subquery over nodes whose bare name, renamed away there, is the null-extended nodes.name.
with me as (select n.id from nodes n where n.id = :id::text), u as (select 1 as k union all select 2) select c.name from me s left join nodes p on false, lateral (select name from nodes x (xid, xparent, xname)) c
