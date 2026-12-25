select status, count(*) as n from tickets group by status having status <> :s
