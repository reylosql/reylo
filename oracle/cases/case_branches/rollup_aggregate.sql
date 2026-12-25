select kind, case when kind = 'comment' then 'c' else min(kind) end as least, case kind when 'follow' then 'f' else max(kind) end as most from activity group by rollup (kind)
