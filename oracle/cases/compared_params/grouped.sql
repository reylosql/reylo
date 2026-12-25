select status, count(*) as n from payments group by status having status <> :s
