select json_object('case', case when id = 1 then true else false end, 'mixed', case when id = 1 then true else 2 end, 'text', case when id = 1 then 'yes' else 'no' end) as doc from payment
