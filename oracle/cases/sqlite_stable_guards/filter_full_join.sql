select json_group_array(b.id) filter (where b.v >= 0) as ids, json_group_array(a.id) filter (where a.s is not null) as aids from aa a full join bb b on b.g = a.g
