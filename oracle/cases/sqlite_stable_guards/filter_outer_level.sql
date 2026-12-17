select (select json_group_array(a.v) filter (where a.v is not null) from bb b where b.g = a.g) as doc from aa a
