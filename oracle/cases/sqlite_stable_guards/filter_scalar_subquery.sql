select json_group_array((select b.v)) filter (where b.v is not null) as doc from bb b
