select json_array(select h from holdings h order by h.id) as rows
