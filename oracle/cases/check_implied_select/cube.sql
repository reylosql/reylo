select name, org_id, count(*) as n from tokens where kind = 'service' group by cube (name, org_id)
