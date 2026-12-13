ENV["RAILS_ENV"] = "test"
%w[DATABASE_URL PRIMARY_DATABASE_URL CABLE_DATABASE_URL].each { |name| ENV.delete(name) }
require "rails"
require "active_record/railtie"
require "active_job/railtie"
require "action_controller/railtie"
require "action_cable/engine"
require "solid_cable"

class Lab < Rails::Application
  config.root = __dir__
  config.load_defaults 8.1
  config.eager_load = false
  config.secret_key_base = SecureRandom.hex(64)
  config.logger = Logger.new(nil)
  config.action_cable.mount_path = nil
  config.action_dispatch.show_exceptions = :none
end

Lab.initialize!
raise "This demo requires unencrypted Solid Cable" if SolidCable.encrypt?
