select distinct on (org_id) name from tokens where kind = 'service' order by org_id, id
