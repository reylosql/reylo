select doc, row_number() over (order by id) as place, lag(doc) over (order by id) as previous from docs
