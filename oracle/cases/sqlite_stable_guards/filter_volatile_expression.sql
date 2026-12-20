select json_group_array(b.r + 1) filter (where b.r + 1 is not null) as doc from bmix b
