select json_group_array(v) filter (where v is not null) over (order by id rows between 1 preceding and current row) as doc from bb
