select count(*) as n, (select (select json_group_array(a.id) filter (where b.id = 1)) from bb b) as doc from aa a where 0
