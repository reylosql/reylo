-- Documents that differ in what may be null stay apart where a constant tells one from the other.
select case when id = 1 then json_object('kind', 'a', 'note', note) else json_object('kind', 'b', 'note', kind) end as doc from payment
