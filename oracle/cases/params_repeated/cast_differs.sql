select id from audit where (:action::text = '' or action = :action::audit_action)
