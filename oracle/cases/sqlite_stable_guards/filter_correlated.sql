select (select json_group_array(b.v) filter (where b.v > a.v) from bb b where b.g = a.g) as doc from aa a
