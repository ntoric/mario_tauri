mod auth;
mod lan;
mod local_db;
mod printer;
mod sync;
mod updater;

use base64::{engine::general_purpose, Engine as _};
use printer::{Device, PrintJob, PrinterService, RawPrintRequest};
use serde::{Deserialize, Serialize};
use tauri::Manager;

// Native Rust printer imports (no go-printer feature)
#[cfg(all(not(feature = "go-printer"), not(target_os = "windows")))]
use printer::USBPrinterService;
#[cfg(all(not(feature = "go-printer"), target_os = "windows"))]
use printer::WindowsPrinterService;
#[cfg(all(not(feature = "go-printer"), not(target_os = "windows")))]
use rusb::UsbContext;

// Go sidecar printer import
#[cfg(feature = "go-printer")]
use printer::GoPrinterService;

/// Create the platform-appropriate printer service.
fn create_printer_service() -> Box<dyn PrinterService + Send + Sync> {
    #[cfg(feature = "go-printer")]
    {
        Box::new(GoPrinterService::new())
    }
    #[cfg(all(not(feature = "go-printer"), not(target_os = "windows")))]
    {
        Box::new(USBPrinterService::new())
    }
    #[cfg(all(not(feature = "go-printer"), target_os = "windows"))]
    {
        Box::new(WindowsPrinterService::new())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct PrinterStatus {
    status: String,
    system: String,
}

#[tauri::command]
async fn get_printer_status() -> Result<PrinterStatus, String> {
    Ok(PrinterStatus {
        status: "online".to_string(),
        system: "Mario Printer Service".to_string(),
    })
}

#[tauri::command]
async fn get_printers() -> Result<Vec<Device>, String> {
    let service = create_printer_service();
    let devices = service.detect_printers()?;
    Ok(devices)
}

#[cfg(all(not(feature = "go-printer"), not(target_os = "windows")))]
#[tauri::command]
async fn debug_usb_devices() -> Result<String, String> {
    let context =
        rusb::Context::new().map_err(|e| format!("Failed to create USB context: {}", e))?;

    let devices_iter = context
        .devices()
        .map_err(|e| format!("Failed to list USB devices: {}", e))?;

    let mut output = String::new();
    output.push_str("All USB Devices:\n");
    output.push_str("================\n");

    for device in devices_iter.iter() {
        let device_desc = device
            .device_descriptor()
            .map_err(|e| format!("Failed to get device descriptor: {}", e))?;

        output.push_str(&format!(
            "VID: {:04x}, PID: {:04x}, Class: {:02x}\n",
            device_desc.vendor_id(),
            device_desc.product_id(),
            device_desc.class_code()
        ));

        if let Ok(config_desc) = device.config_descriptor(0) {
            for interface in config_desc.interfaces() {
                for interface_desc in interface.descriptors() {
                    output.push_str(&format!(
                        "  Interface Class: {:02x}\n",
                        interface_desc.class_code()
                    ));
                }
            }
        }
        output.push_str("\n");
    }

    Ok(output)
}

#[cfg(any(feature = "go-printer", target_os = "windows"))]
#[tauri::command]
async fn debug_usb_devices() -> Result<String, String> {
    let service = create_printer_service();
    let devices = service.detect_printers()?;

    let mut output = String::new();
    output.push_str("Available Printers:\n");
    output.push_str("===================\n");
    for dev in &devices {
        output.push_str(&format!("Name: {}, Type: {}\n", dev.name, dev.device_type));
    }
    Ok(output)
}

#[tauri::command]
async fn save_csv_file(content: String, default_filename: String) -> Result<String, String> {
    // Fallback method - try to write to Downloads folder
    let mut path = dirs::download_dir().unwrap_or_else(|| std::env::current_dir().unwrap());
    path.push(&default_filename);

    std::fs::write(&path, content).map_err(|e| format!("Failed to write file: {}", e))?;
    Ok(format!("File saved to: {}", path.display()))
}

#[tauri::command]
async fn print_job(print_data: serde_json::Value) -> Result<String, String> {
    if let Ok(job) = serde_json::from_value::<PrintJob>(print_data.clone()) {
        println!(
            "Received PrintJob for {}, type: {}",
            job.printer.name.as_ref().unwrap_or(&"unknown".to_string()),
            job.job_type
        );

        let service = create_printer_service();
        let printer_name = job
            .printer
            .name
            .clone()
            .unwrap_or_else(|| "default".to_string());

        let data = printer::render_print_job(&job)
            .map_err(|e| format!("Failed to render print job: {}", e))?;

        service
            .print(&printer_name, &data)
            .map_err(|e| format!("Printing failed: {}", e))?;

        Ok("Printed successfully".to_string())
    } else if let Ok(req) = serde_json::from_value::<RawPrintRequest>(print_data) {
        println!(
            "Received raw print job for {}, length: {}",
            req.printer_name,
            req.data.len()
        );

        let data = general_purpose::STANDARD
            .decode(&req.data)
            .map_err(|e| format!("Failed to decode base64 data: {}", e))?;

        let service = create_printer_service();
        service
            .print(&req.printer_name, &data)
            .map_err(|e| format!("Printing failed: {}", e))?;

        Ok("Printed successfully".to_string())
    } else {
        Err("Invalid request format. Expected PrintJob or RawPrintRequest JSON.".to_string())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_store::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_printer_status,
            get_printers,
            print_job,
            debug_usb_devices,
            save_csv_file,
            local_db::local_db_info,
            local_db::local_db_status,
            local_db::catalog::catalog_list_categories,
            local_db::catalog::catalog_list_items,
            local_db::catalog::catalog_create_category,
            local_db::catalog::catalog_update_category,
            local_db::catalog::catalog_delete_category,
            local_db::catalog::catalog_reorder_categories,
            local_db::catalog::catalog_create_item,
            local_db::catalog::catalog_update_item,
            local_db::catalog::catalog_delete_item,
            local_db::expenses::expense_list_categories,
            local_db::expenses::expense_create_category,
            local_db::expenses::expense_update_category,
            local_db::expenses::expense_delete_category,
            local_db::expenses::expense_list,
            local_db::expenses::expense_create,
            local_db::expenses::expense_update,
            local_db::expenses::expense_delete,
            local_db::inventory::inventory_list_materials,
            local_db::inventory::inventory_create_material,
            local_db::inventory::inventory_update_material,
            local_db::inventory::inventory_delete_material,
            local_db::inventory::inventory_list_purchases,
            local_db::inventory::inventory_create_purchase,
            local_db::inventory::inventory_update_purchase,
            local_db::inventory::inventory_delete_purchase,
            local_db::inventory::inventory_list_transactions,
            local_db::inventory::inventory_create_transaction,
            local_db::inventory::inventory_delete_transaction,
            local_db::inventory::inventory_get_recipe,
            local_db::inventory::inventory_set_recipe,
            local_db::inventory::inventory_recipe_costs,
            local_db::pos::pos_list_orders,
            local_db::pos::pos_get_order,
            local_db::pos::pos_create_order,
            local_db::pos::pos_update_order,
            local_db::pos::pos_complete_order,
            local_db::pos::pos_cancel_order,
            local_db::pos::pos_merge_orders,
            local_db::pos::pos_save_ebill,
            local_db::pos::pos_create_parcel,
            local_db::pos::pos_save_print,
            local_db::pos::pos_create_bill,
            local_db::pos::pos_list_bills,
            local_db::pos::pos_get_bill,
            local_db::pos::pos_preview_bill,
            local_db::pos::pos_next_invoice_no,
            local_db::pos::pos_list_tables,
            local_db::pos::pos_list_table_sections,
            local_db::tables::tables_create,
            local_db::tables::tables_update,
            local_db::tables::tables_delete,
            local_db::tables::sections_create,
            local_db::tables::sections_rename,
            local_db::tables::sections_set_default,
            local_db::tables::sections_delete,
            local_db::business::store_list,
            local_db::business::store_get,
            local_db::business::store_update,
            lan::lan_status,
            lan::lan_set_enabled,
            lan::lan_new_pairing_code,
            lan::lan_set_device_blocked,
            lan::lan_forget_device,
            auth::auth_login,
            auth::auth_restore,
            auth::auth_refresh_session,
            auth::auth_logout,
            sync::sync_set_context,
            sync::sync_now,
            sync::sync_get_status,
            updater::app_version,
            updater::check_for_updates,
            updater::download_and_install_update,
            updater::check_for_downgrade,
            updater::download_and_install_downgrade
        ])
        .setup(|app| {
            // Ensure the local SQLite DB exists (created on first launch) and is migrated.
            // Failure is logged, not fatal: the app still works against the cloud API.
            // Permission problems are recovered from where possible (see
            // local_db/location.rs); the outcome is exposed via local_db_status.
            let (db, status) = local_db::init(app.handle());
            if let Some(err) = &status.error {
                eprintln!("[local_db] Initialization failed, running cloud-only: {err}");
            }
            app.manage(status);
            if let Some(db) = db {
                app.manage(db);
                // Native sign-in (device key) + periodic validity check.
                if let Err(e) = auth::start(app.handle()) {
                    eprintln!("[auth] Failed to start: {e}");
                }
                // Background cloud sync of the local catalog.
                if let Err(e) = sync::start(app.handle()) {
                    eprintln!("[sync] Failed to start: {e}");
                }
                // Local-network server for the mobile app.
                if let Err(e) = lan::start(app.handle()) {
                    eprintln!("[lan] Failed to start: {e}");
                }
            }

            // Quiet startup update check (release builds only) — native dialog prompt.
            if !cfg!(debug_assertions) {
                updater::spawn_startup_check(app.handle().clone());
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
