select count(*) as n, (select (select json_group_array(a.id + b.id)) from bb b) as doc from aa a where 0
