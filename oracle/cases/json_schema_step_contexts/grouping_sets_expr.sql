select doc -> 'pair' -> -1 as p, doc['pair'][0] as f, count(*) as n from docs group by grouping sets ((doc -> 'pair' -> -1, doc['pair'][0]), ())
