FROM public.assignments a
JOIN public.role_privileges rp ON rp.role_id=a.role_id
JOIN public.privileges p ON p.id=rp.privilege_id
JOIN public.users u ON u.id=a.user_id
WHERE a.deleted_at IS NULL AND u.is_active
