select a, max(b) as m from docs group by a having max(b) is not null
