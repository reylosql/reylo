select json_array(id = 1, count(*) over (), lag(price) over (order by id)) as doc from entries
