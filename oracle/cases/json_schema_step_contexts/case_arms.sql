select case when id > 2 then doc['pair'][-1] else doc -> 'mix' -> 0 end as v, case when doc is not null then doc -> 'deep' -> -1 -> -1 end as w from docs
