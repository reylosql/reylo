-- A NULL read back as a column of a query is a column, as it is at the top.
select json_object('n', s.n) as doc, s.n, null as bare from (select null as n from payment) s
