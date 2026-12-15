select u.label from positions u where u.id in (select p.id from positions p group by {ts 1})
