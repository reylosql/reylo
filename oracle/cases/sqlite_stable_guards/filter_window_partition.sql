select json_group_array(v) filter (where v is not null) over (partition by g) as doc from bb
