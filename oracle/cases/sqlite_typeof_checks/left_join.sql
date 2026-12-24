select j.id, p.id as child, p.run_at from jobs j left join jobs p on p.parent = j.id
