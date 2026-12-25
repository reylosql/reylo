-- Elsewhere they are one that may hold it.
select case when id = 1 then json_object('note', note) else json_object('note', kind) end as doc from payment
