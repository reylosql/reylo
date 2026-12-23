-- A place where one branch writes a constant and another reads a column holds every value.
select case when note is null then jsonb_build_object('note', 'none', 'n', 0) else jsonb_build_object('note', kind, 'n', id) end as doc from payment
