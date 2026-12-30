select t.id, t.title, u.name as assignee
from tasks t
left join users u on u.id = t.assignee_id
