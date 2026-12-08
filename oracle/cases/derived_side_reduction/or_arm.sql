select lb.template_version_id from workspaces w left join (select workspace_id, template_version_id, transition from wb) lb on lb.workspace_id = w.id where lb.transition = 'start' or w.id is not null
