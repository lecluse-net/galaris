#[test]
fn legacy_restore_keeps_private_mount_without_later_executions() -> Result<()> {
    workspace(&env::temp_dir(), "legacy", |root| {
        let staged = root.join("staged");
        fs::create_dir(&staged)?;
        fs::create_dir(root.join("runs"))?;
        fs::write(root.join("runs/newer"), "retired")?;
        provision_legacy_runs(root, &staged)?;
        let runs = staged.join("runs");
        let meta = runs.metadata()?;
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), root.join("runs").metadata()?.uid());
        assert_eq!(fs::read_dir(runs)?.count(), 0);
        Ok(())
    })
}
