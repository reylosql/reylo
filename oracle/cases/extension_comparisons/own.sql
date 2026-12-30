select heat = heat as h, heat = row(1)::temp as r, heat in (row(1)::temp) as i from people
