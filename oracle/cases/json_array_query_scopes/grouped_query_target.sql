select json_array(select h.owner_id + sum(h.cost) from holdings h group by h.owner_id) as totals
