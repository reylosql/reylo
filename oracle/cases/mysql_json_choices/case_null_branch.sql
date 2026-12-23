select case id when 1 then json_object('a', tag) when 2 then null else json_array(price) end as doc from entries
