-- A constant read back as a column of a query is a column's text, as it is at the top.
select jsonb_build_object('kind', s.kind) as doc, s.kind from (select 'card' as kind from payment union all select 'bank' from payment) s
