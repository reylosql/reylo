select json_group_array(b.v) as doc from aa a join bflip b on b.v >= a.v
