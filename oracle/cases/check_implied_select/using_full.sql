select name from tokens full join kinds using (kind, org_id) where kind = 'service'
