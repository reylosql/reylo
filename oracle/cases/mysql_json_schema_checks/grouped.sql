select payload, count(*) as n, max(id) as latest from events group by payload with rollup
