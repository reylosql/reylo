select l.id from (select 1 as owner) a left join links l on l.owner = a.owner and l.state = 'open' and l.code = 0
