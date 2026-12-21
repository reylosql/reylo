-- The common type converts the typed NULL to a value.
select t.y, jsonb_build_object('value', t.y) as doc from sample s left join sample t on false
where (case when s.id = 0 then t.y else null::maybe_value end) is not null
