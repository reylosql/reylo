select json_group_array(b.id) as ids, json_group_array(b.v) as vs from aa a left join bflip b on b.g = a.g where b.v is not null
