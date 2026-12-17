select max(amt) as best, json_arrayagg(id) as ids from sales having 0 <> count(distinct amt)
