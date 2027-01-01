insert into orders (details) select cast(:details as json) as d having d ->> '$.status' = 'open'
