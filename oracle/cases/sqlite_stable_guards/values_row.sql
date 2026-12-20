select json_group_array(b.column1) as doc from (values (1), (case when random() < 0 then 2 end), (3)) b where b.column1 is not null
