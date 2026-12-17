select json_group_array(b.v + b.r) as sums, json_group_array(b.v) as vs from bmix b where b.v is not null and b.r is not null
