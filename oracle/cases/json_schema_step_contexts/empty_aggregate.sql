select max(doc #>> '{deep,0,0,k}') as m, min(doc['pair'][0]::text) as f from docs where id < 0
