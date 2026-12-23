-- Documents that differ in what may be null are one that may hold it, with the constants of each.
select case when id = 1 then json_object('kind', 'a', 'note', note) else json_object('kind', 'b', 'note', kind) end as doc from payment
