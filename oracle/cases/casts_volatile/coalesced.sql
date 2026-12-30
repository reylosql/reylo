select id, coalesce(urgency, priority) as due from tickets where coalesce(urgency, priority) is not null
