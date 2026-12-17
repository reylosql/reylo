select json_group_array(a.id) filter (where a.v is not null) as ids, json_group_array(a.id) as every from aa a right join bb b on b.id = a.id
