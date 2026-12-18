select json_array(select row(h.id, h.tag) from holdings h order by h.id) as rows
