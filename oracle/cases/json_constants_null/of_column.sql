-- A NULL read back as a column of a query is a column, as it is at the top.
select jsonb_build_object('n', s.n) as doc, to_jsonb(s) as whole, s.n, null as bare from (select null::int as n from payment) s
